//! Unit tests for `device_tree_ui` copy purity and PCIe/USB filter matchers.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PcieDeviceInfo, UsbDeviceNode};

use super::{
    DeviceTreeFilter, format_device_tree_count_badge, pcie_matches_filter, usb_matches_filter,
};

#[test]
fn device_tree_filter_labels_and_badges_obey_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for f in DeviceTreeFilter::ALL {
            let lbl = f.label(loc);
            assert!(
                validate_single_language_copy(loc, lbl).is_ok(),
                "filter label violation ({loc:?}): {lbl:?}"
            );
        }
        let badge = format_device_tree_count_badge(18, 6, loc);
        assert!(
            validate_single_language_copy(loc, &badge).is_ok(),
            "count badge violation ({loc:?}): {badge:?}"
        );
        let iommu = "IOMMU #14";
        assert!(
            validate_single_language_copy(loc, iommu).is_ok(),
            "IOMMU badge violation ({loc:?}): {iommu:?}"
        );
        let spd = "5000 Mbps";
        assert!(
            validate_single_language_copy(loc, spd).is_ok(),
            "Mbps badge violation ({loc:?}): {spd:?}"
        );
    }
}

#[test]
fn pcie_and_usb_filter_matchers_filter_by_iommu_driver_and_query() {
    let pcie_gpu = PcieDeviceInfo {
        bdf: "0000:03:00.0".into(),
        vendor_id: "8086".into(),
        device_id: "e20b".into(),
        class_code: "0x030000".into(),
        class_name: "VGA compatible controller".into(),
        vendor_name: "Intel Corporation".into(),
        device_name: "Arc B580".into(),
        driver: Some("xe".into()),
        current_link_speed: Some("16.0 GT/s PCIe".into()),
        current_link_width: Some(8),
        runtime_status: Some("active".into()),
        iommu_group: Some(14),
    };
    let pcie_ungrouped = PcieDeviceInfo {
        bdf: "0000:00:00.0".into(),
        vendor_id: "8086".into(),
        device_id: "7d00".into(),
        class_code: "0x060000".into(),
        class_name: "Host bridge".into(),
        vendor_name: "Intel Corporation".into(),
        device_name: "Host Bridge".into(),
        driver: None,
        current_link_speed: None,
        current_link_width: None,
        runtime_status: None,
        iommu_group: None,
    };
    assert!(pcie_matches_filter(
        &pcie_gpu,
        "14",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(pcie_matches_filter(&pcie_gpu, "xe", DeviceTreeFilter::Pcie));
    assert!(!pcie_matches_filter(
        &pcie_ungrouped,
        "",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(!pcie_matches_filter(&pcie_gpu, "", DeviceTreeFilter::Usb));

    let usb = UsbDeviceNode {
        sysfs_id: "3-10.4".into(),
        vendor_id: "1532".into(),
        product_id: "00c5".into(),
        manufacturer: "Razer".into(),
        product_name: "DeathAdder V3".into(),
        speed_mbps: Some("1000".into()),
        power_control: "on".into(),
        interface_drivers: vec!["usbhid".into()],
        is_root_hub: false,
    };
    assert!(usb_matches_filter(&usb, "usbhid", DeviceTreeFilter::Usb));
    assert!(usb_matches_filter(&usb, "1532:00c5", DeviceTreeFilter::All));
    assert!(!usb_matches_filter(&usb, "", DeviceTreeFilter::Pcie));
}
